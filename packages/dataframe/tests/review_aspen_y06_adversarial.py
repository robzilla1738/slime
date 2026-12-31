#!/usr/bin/env python3
"""Independent blind adversarial review test suite for Y06 (packages/dataframe).

Written strictly from public API inspection before reading author tests.
Builds one probe binary via `slime build` and executes controls + adversarial
cases as separate subprocess invocations (so panics/hangs are isolated).
"""

from __future__ import annotations

import json
import os
import sqlite3
import struct
import subprocess
import sys
import tempfile
import xml.etree.ElementTree as ET
from pathlib import Path

import pyarrow as pa
import pyarrow.ipc as pa_ipc
import pyarrow.parquet as pq


PROBE_SRC = r"""
use dataframe.{
    ColType, DfError, Column, DataFrame,
    CmpOp, FilterPred, JoinKind, AggKind, AggSpec, WindowKind, WindowSpec,
    filter_frame, stable_join, group_by_agg, apply_window, sort_frame_by_col,
    PlanQuery, execute_plan_query, plan_report_to_json,
    parse_csv_frame, write_csv_frame,
    parse_ndjson_frame, write_ndjson_frame,
    write_arrow_ipc_stream, read_arrow_ipc_stream,
    write_parquet_uncompressed, read_parquet_uncompressed,
    stream_csv_group_sum, stream_ndjson_group_sum,
    render_bar_chart_svg, render_line_chart_svg, render_histogram_svg,
}

fn read_must(name: str) -> Vec<u8> uses { Fs, Process, Console } {
    match Fs.read_bytes(name) {
        Ok(b) => {
            if b.len() == 0usize {
                Console.eprintln("READ_EMPTY")
                Process.exit(3i32)
            }
            b
        }
        Err(_) => {
            Console.eprintln("READ_ERR")
            Process.exit(3i32)
            Vec.new()
        }
    }
}

fn write_all(name: str, data: [u8]) uses { Fs } {
    match Fs.open(name, 14u32) {
        Ok(f) => {
            let mut mf = f
            let mut off = 0usize
            while off < data.len() {
                match mf.write(data[off..data.len()]) {
                    Ok(0usize) => { break }
                    Ok(n) => { off += n }
                    Err(_) => { break }
                }
            }
            let _ = mf.close()
        }
        Err(_) => {}
    }
}

fn emit(tag: str, msg: str) uses { Console } {
    let mut s = String.from(tag)
    s.push_str(":")
    s.push_str(msg)
    println(s.as_str())
}

fn emit_u64(tag: str, v: u64) uses { Console } {
    let mut s = String.from(tag)
    s.push_str(":")
    s.push_u64_dec(v)
    println(s.as_str())
}

pub fn main() uses { Process, Console, Fs } {
    if Process.arg_count() < 2u32 { Process.exit(2i32); return }
    let cmd = Process.arg(1u32)

    if cmd == "controls" {
        let mut id = Column.new_empty("id", .Int64)
        let mut g = Column.new_empty("g", .Utf8)
        let mut x = Column.new_empty("x", .Int64)
        id.push_i64(1i64); g.push_str("a"); x.push_i64(5i64)
        id.push_i64(2i64); g.push_str("a"); x.push_null()
        id.push_i64(3i64); g.push_str("b"); x.push_i64(10i64)
        id.push_i64(4i64); g.push_str("c"); x.push_i64(7i64)
        id.push_i64(5i64); g.push_str("c"); x.push_i64(7i64)
        id.push_i64(6i64); g.push_null();   x.push_null()
        let mut cols: Vec<Column> = Vec.new()
        cols.push(id); cols.push(g); cols.push(x)
        let df = match DataFrame.from_columns(cols) { Ok(d) => d, Err(e) => { emit("FAIL", e.message.as_str()); return } }

        let pne: [FilterPred] = [FilterPred.i64_cmp("x", .Ne, 5i64)]
        match filter_frame(df, pne) {
            Ok(f) => if f.rows == 3usize { emit("PASS", "sql3vl_ne") } else { emit("FAIL", "sql3vl_ne_rows") },
            Err(e) => emit("FAIL", e.message.as_str()),
        }
        match sort_frame_by_col(df, "x", true) {
            Ok(sd) => {
                let first_null = !sd.cols[2usize].is_valid(0usize)
                let last_null = !sd.cols[2usize].is_valid(sd.rows - 1usize)
                emit("OBS_SORT_DESC", if first_null { "nulls_first" } else if last_null { "nulls_last" } else { "other" })
            }
            Err(e) => emit("FAIL", e.message.as_str()),
        }
        let empty_df = df.slice(0usize, 0usize)
        let ge: [str] = []
        let aa: [AggSpec] = [
            AggSpec { col: String.from("id"), kind: .CountRows, alias: String.from("cnt") },
            AggSpec { col: String.from("x"), kind: .Sum, alias: String.from("s") },
            AggSpec { col: String.from("x"), kind: .Mean, alias: String.from("m") },
            AggSpec { col: String.from("x"), kind: .Stddev, alias: String.from("sd") },
        ]
        match group_by_agg(empty_df, ge, aa) {
            Ok(gr) => {
                if gr.rows == 1usize && gr.cols[0usize].i64_vals[0usize] == 0i64 && !gr.cols[1usize].is_valid(0usize) && !gr.cols[2usize].is_valid(0usize) && !gr.cols[3usize].is_valid(0usize) {
                    emit("PASS", "empty_global_agg")
                } else { emit("FAIL", "empty_global_agg") }
            }
            Err(e) => emit("FAIL", e.message.as_str()),
        }
        let gc: [str] = ["g"]
        let ags: [AggSpec] = [AggSpec { col: String.from("x"), kind: .Stddev, alias: String.from("sd") }]
        match group_by_agg(df, gc, ags) {
            Ok(gr) => {
                if !gr.cols[1usize].is_valid(0usize) && !gr.cols[1usize].is_valid(1usize) && gr.cols[1usize].is_valid(2usize) && gr.cols[1usize].f64_vals[2usize] == 0.0f64 && !gr.cols[1usize].is_valid(3usize) {
                    emit("PASS", "stddev_edges")
                } else { emit("FAIL", "stddev_edges") }
            }
            Err(e) => emit("FAIL", e.message.as_str()),
        }
        return
    }

    if cmd == "csv" && Process.arg_count() >= 4u32 {
        let mode = Process.arg(2u32)
        let data = read_must(Process.arg(3u32))
        let names: [str] = ["id", "name"]
        let types: [ColType] = [.Int64, .Utf8]
        if mode == "stream_mem" {
            match stream_csv_group_sum(data.as_slice(), "name", "id", 10usize, 4usize) {
                Ok(_) => emit("BUG", "memlimit_bypassed"),
                Err(e) => emit("PASS", e.message.as_str()),
            }
            return
        }
        match parse_csv_frame(data.as_slice(), names, types) {
            Ok(d) => {
                if mode == "utf8" {
                    write_all("out_csv_utf8.txt", d.cols[1usize].str_vals[0usize].as_bytes())
                    emit("OK", "wrote")
                } else if mode == "embedded_nl" {
                    emit_u64("ROWS", d.rows.to_u64())
                } else {
                    emit("ACCEPTED", d.format_tsv().as_str())
                }
            }
            Err(e) => emit("REJECTED", e.message.as_str()),
        }
        return
    }

    if cmd == "csv_float" {
        let mut fc = Column.new_empty("v", .Float64)
        fc.push_f64(1.23456789f64)
        fc.push_f64(0.00001f64)
        let mut cs: Vec<Column> = Vec.new(); cs.push(fc)
        match DataFrame.from_columns(cs) {
            Ok(d) => { write_all("out_csv_float.txt", write_csv_frame(d).as_bytes()); emit("OK", "wrote") }
            Err(e) => emit("FAIL", e.message.as_str()),
        }
        return
    }

    if cmd == "ndjson" && Process.arg_count() >= 4u32 {
        let mode = Process.arg(2u32)
        let data = read_must(Process.arg(3u32))
        let names: [str] = ["id", "name"]
        let types: [ColType] = [.Int64, .Utf8]
        if mode == "stream_dup" {
            match stream_ndjson_group_sum(data.as_slice(), "name", "id", 10usize, 0usize) {
                Ok(r) => emit_u64("STREAM_ROWS", r.total_rows.to_u64()),
                Err(e) => emit("REJECTED", e.message.as_str()),
            }
            return
        }
        match parse_ndjson_frame(data.as_slice(), names, types) {
            Ok(d) => {
                if mode == "utf8" {
                    write_all("out_ndj_utf8.txt", d.cols[1usize].str_vals[0usize].as_bytes())
                    emit("OK", "wrote")
                } else {
                    emit("ACCEPTED", d.format_tsv().as_str())
                }
            }
            Err(e) => emit("REJECTED", e.message.as_str()),
        }
        return
    }

    if cmd == "ndjson_trunc" && Process.arg_count() >= 3u32 {
        let data = read_must(Process.arg(2u32))
        let names: [str] = ["id"]
        let types: [ColType] = [.Int64]
        match parse_ndjson_frame(data.as_slice(), names, types) {
            Ok(_) => emit("ACCEPTED", "ndjson_trunc"),
            Err(e) => emit("REJECTED", e.message.as_str()),
        }
        return
    }

    if cmd == "arrow" && Process.arg_count() >= 4u32 {
        let mode = Process.arg(2u32)
        let data = read_must(Process.arg(3u32))
        match read_arrow_ipc_stream(data.as_slice()) {
            Ok(d) => {
                if mode == "utf8" {
                    write_all("out_arrow_utf8.txt", d.cols[0usize].str_vals[0usize].as_bytes())
                    emit("OK", "wrote")
                } else if mode == "rows" {
                    emit_u64("ROWS", d.rows.to_u64())
                } else {
                    emit("ACCEPTED", d.format_tsv().as_str())
                }
            }
            Err(e) => emit("REJECTED", e.message.as_str()),
        }
        return
    }

    if cmd == "parquet" && Process.arg_count() >= 4u32 {
        let mode = Process.arg(2u32)
        let data = read_must(Process.arg(3u32))
        match read_parquet_uncompressed(data.as_slice()) {
            Ok(d) => {
                if mode == "utf8" {
                    write_all("out_pq_utf8.txt", d.cols[0usize].str_vals[0usize].as_bytes())
                    emit("OK", "wrote")
                } else if mode == "rows" {
                    emit_u64("ROWS", d.rows.to_u64())
                } else {
                    emit("ACCEPTED", d.format_tsv().as_str())
                }
            }
            Err(e) => emit("REJECTED", e.message.as_str()),
        }
        return
    }

    if cmd == "groupby_sum_utf8" {
        let mut s = Column.new_empty("s", .Utf8); s.push_str("abc")
        let mut cs: Vec<Column> = Vec.new(); cs.push(s)
        let df = match DataFrame.from_columns(cs) { Ok(d) => d, Err(e) => { emit("FAIL", e.message.as_str()); return } }
        let g: [str] = []
        let a: [AggSpec] = [AggSpec { col: String.from("s"), kind: .Sum, alias: String.from("bad") }]
        match group_by_agg(df, g, a) {
            Ok(_) => emit("ACCEPTED", "groupby_sum_utf8"),
            Err(e) => emit("REJECTED", e.message.as_str()),
        }
        return
    }

    if cmd == "window_runningsum_utf8" {
        let mut o = Column.new_empty("o", .Int64); o.push_i64(1i64)
        let mut s = Column.new_empty("s", .Utf8); s.push_str("abc")
        let mut cs: Vec<Column> = Vec.new(); cs.push(o); cs.push(s)
        let mut df = match DataFrame.from_columns(cs) { Ok(d) => d, Err(e) => { emit("FAIL", e.message.as_str()); return } }
        let w = WindowSpec { partition_col: String.new(), order_col: String.from("o"), value_col: String.from("s"), kind: .RunningSum, param: 0usize, desc: false, alias: String.from("rs") }
        match apply_window(mut df, w) {
            Ok(_) => emit("ACCEPTED", "window_runningsum_utf8"),
            Err(e) => emit("REJECTED", e.message.as_str()),
        }
        return
    }

    if cmd == "svg_escape" {
        let mut lbls: Vec<String> = Vec.new()
        let mut vals: Vec<f64> = Vec.new()
        lbls.push(String.from("<script>alert(\"x\")</script> & 'café'"))
        vals.push(12.5f64)
        let svg = render_bar_chart_svg("T<>&\"' café", lbls.as_slice(), vals.as_slice(), 320u32, 200u32)
        write_all("out_chart.svg", svg.as_bytes())
        emit("OK", "wrote")
        return
    }

    if cmd == "svg_nan" {
        let mut lbls: Vec<String> = Vec.new()
        let mut vals: Vec<f64> = Vec.new()
        lbls.push(String.from("a")); vals.push(0.0f64 / 0.0f64)
        let svg = render_bar_chart_svg("NaN", lbls.as_slice(), vals.as_slice(), 320u32, 200u32)
        write_all("out_nan.svg", svg.as_bytes())
        emit("OK", "wrote")
        return
    }

    if cmd == "plan_json" {
        let mut c = Column.new_empty("k", .Int64); c.push_i64(1i64)
        let mut cs: Vec<Column> = Vec.new(); cs.push(c)
        let df = match DataFrame.from_columns(cs) { Ok(d) => d, Err(e) => { emit("FAIL", e.message.as_str()); return } }
        let mut sn = String.from("a"); let _ = sn.push_scalar(8u32); sn.push_str("_café")
        let q = PlanQuery {
            source_name: sn, filters: Vec.new(), projected_cols: Vec.new(), has_join: false, join_kind: .Inner,
            left_key: String.new(), right_key: String.new(), right_prefix: String.new(),
            group_cols: Vec.new(), aggs: Vec.new(), has_window: false,
            window: WindowSpec { partition_col: String.new(), order_col: String.new(), value_col: String.new(), kind: .RowNumber, param: 0usize, desc: false, alias: String.new() },
            sort_col: String.new(), sort_desc: false, has_limit: false, limit: 0usize,
        }
        match execute_plan_query(take df, DataFrame.empty(), take q) {
            Ok((_, rep)) => { write_all("out_plan.json", plan_report_to_json(rep).as_bytes()); emit("OK", "wrote") }
            Err(e) => emit("FAIL", e.message.as_str()),
        }
        return
    }

    Console.eprintln("UNKNOWN_CMD")
    Process.exit(2i32)
}
"""


def build_arrow_neg_bodylen() -> bytes:
    meta = bytearray()
    meta += struct.pack("<I", 16)
    meta += struct.pack("<HHHHHH", 12, 24, 4, 6, 8, 16)
    meta += struct.pack("<iHBBIIq", 12, 4, 1, 0, 0, 0, -1)
    return struct.pack("<II", 0xFFFFFFFF, len(meta)) + bytes(meta)


def build_arrow_short_bufs() -> bytes:
    t = pa.table({"x": pa.array([42], type=pa.int64())})
    sink = pa.BufferOutputStream()
    with pa_ipc.new_stream(sink, t.schema) as w:
        w.write_table(t)
    raw = sink.getvalue().to_pybytes()
    meta_len = struct.unpack_from("<I", raw, 4)[0]
    schema_msg = raw[: 8 + meta_len]
    meta = bytearray()
    meta += struct.pack("<I", 16)
    meta += struct.pack("<HHHHHH", 12, 24, 4, 6, 8, 16)
    meta += struct.pack("<iHBBIIq", 12, 4, 3, 0, 28, 0, 0)
    meta += struct.pack("<HHHHHH", 10, 24, 8, 16, 20, 0)
    meta += struct.pack("<iIqII", 12, 0, 1, 8, 8)
    meta += struct.pack("<II", 0, 0)
    return schema_msg + struct.pack("<II", 0xFFFFFFFF, len(meta)) + bytes(meta) + struct.pack("<II", 0xFFFFFFFF, 0)


def build_parquet_overflow_ftlen() -> bytes:
    return b"PAR1" + struct.pack("<I", 0xFFFFFFF8) + b"PAR1"


def build_parquet_rle_zero_bitpack() -> bytes:
    t = pa.table({"x": pa.array([7], type=pa.int64())})
    buf = pa.BufferOutputStream()
    pq.write_table(t, buf, compression="NONE", use_dictionary=False)
    raw = bytearray(buf.getvalue().to_pybytes())
    # Find 4-byte def_levels length prefix followed by single RLE/bitpack byte pair
    for pat in (b"\x02\x01", b"\x03\x01"):
        idx = raw.find(struct.pack("<I", 2) + pat)
        if idx >= 0:
            raw[idx + 4] = 0x01  # hdr=1 => groups=0 => infinite loop if unchecked
            raw[idx + 5] = 0x00
            return bytes(raw)
    # Fallback: write via pyarrow with 2 rows containing null so def levels exist
    t2 = pa.table({"x": pa.array([7, None], type=pa.int64())})
    buf2 = pa.BufferOutputStream()
    pq.write_table(t2, buf2, compression="NONE", use_dictionary=False)
    raw2 = bytearray(buf2.getvalue().to_pybytes())
    idx = raw2.find(struct.pack("<I", 2) + b"\x03\x01")
    if idx >= 0:
        raw2[idx + 4] = 0x01
        raw2[idx + 5] = 0x00
    return bytes(raw2)


def run_bin(bin_path: Path, args: list[str], cwd: Path, timeout: int = 10) -> tuple[int, str, str]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd.resolve())
    try:
        cp = subprocess.run([str(bin_path), *args], cwd=cwd, env=env, capture_output=True, text=True, timeout=timeout)
        return cp.returncode, cp.stdout.strip(), cp.stderr.strip()
    except subprocess.TimeoutExpired:
        return -99, "", f"TIMEOUT({timeout}s)"


def main() -> int:
    if len(sys.argv) < 2:
        print("usage: review_aspen_y06_adversarial.py <slime-bin> [df-dir]", file=sys.stderr)
        return 2
    slime_bin = Path(sys.argv[1]).resolve()
    df_dir = Path(sys.argv[2]).resolve() if len(sys.argv) >= 3 else Path(__file__).resolve().parent.parent

    findings: list[str] = []
    controls_ok: list[str] = []

    with tempfile.TemporaryDirectory(prefix="y06_aspen_adv_") as td:
        work = Path(td)
        pkg = work / "probe_pkg"
        (pkg / "src").mkdir(parents=True)
        (pkg / "slime.toml").write_text(
            '[package]\nname = "probe_y06_aspen"\nversion = "0.1.0"\nedition = "2026"\n\n'
            '[[bin]]\nname = "probe_bin"\npath = "src/main.slime"\n\n'
            '[dependencies]\n'
            f'dataframe = {{ path = "{df_dir.resolve()}", capabilities = [] }}\n',
            encoding="utf-8",
        )
        (pkg / "src" / "main.slime").write_text(PROBE_SRC, encoding="utf-8")
        out_dir = work / "out"
        build = subprocess.run(
            [str(slime_bin), "build", str(pkg), "--offline", "--out", str(out_dir)],
            capture_output=True,
            text=True,
        )
        if build.returncode != 0:
            print("BUILD FAILED:\n", build.stdout, build.stderr)
            return 2
        bin_path = out_dir / "probe_y06_aspen"
        data_dir = work / "data"
        data_dir.mkdir()

        # Prepare Arrow / Parquet fixtures via PyArrow
        t_utf8 = pa.table({"s": pa.array(["caf\u00e9", None, 'a,b"c'], type=pa.string()), "n": pa.array([1, 2, 3], type=pa.int64())})
        buf = pa.BufferOutputStream()
        with pa_ipc.new_stream(buf, t_utf8.schema) as w:
            w.write_table(t_utf8)
        arrow_utf8 = buf.getvalue().to_pybytes()

        b1 = pa.record_batch({"k": pa.array([1, 2], type=pa.int64())})
        b2 = pa.record_batch({"k": pa.array([3, 4, 5], type=pa.int64())})
        buf2 = pa.BufferOutputStream()
        with pa_ipc.new_stream(buf2, b1.schema) as w:
            w.write_batch(b1)
            w.write_batch(b2)
        arrow_multi_batch = buf2.getvalue().to_pybytes()

        t_rg = pa.table({"k": pa.array([10, 20, 30, 40, 50], type=pa.int64())})
        b_rg = pa.BufferOutputStream()
        pq.write_table(t_rg, b_rg, row_group_size=2, compression="NONE", use_dictionary=False)
        pq_multi_rg = b_rg.getvalue().to_pybytes()

        b_sn = pa.BufferOutputStream()
        pq.write_table(t_rg, b_sn, compression="SNAPPY", use_dictionary=False)
        pq_snappy = b_sn.getvalue().to_pybytes()

        t_dict = pa.table({"s": pa.array(["east", "west", "east", "west", "east"], type=pa.string())})
        b_di = pa.BufferOutputStream()
        pq.write_table(t_dict, b_di, compression="NONE", use_dictionary=True)
        pq_dict = b_di.getvalue().to_pybytes()

        b_pu = pa.BufferOutputStream()
        pq.write_table(t_utf8, b_pu, compression="NONE", use_dictionary=False)
        pq_utf8 = b_pu.getvalue().to_pybytes()

        files = {
            "csv_unclosed.csv": b'id,name\n1,"unclosed\n',
            "csv_embedded_nl.csv": b'id,name\n1,"hello\nworld"\n',
            "csv_ragged.csv": b"id,name\n1,a,extra\n",
            "csv_i64_overflow.csv": b"id,name\n99999999999999999999999999,x\n",
            "csv_utf8.csv": "id,name\n1,café\n".encode("utf-8"),
            "ndj_trailing.ndjson": b'{"id":1,"name":"a"}GARBAGE\n',
            "ndj_dupkey.ndjson": b'{"id":1,"id":2,"name":"a"}\n',
            "ndj_trailcomma.ndjson": b'{"id":1,"name":"a",}\n',
            "ndj_typemismatch.ndjson": b'{"id":"oops","name":"a"}\n',
            "ndj_utf8.ndjson": '{"id":1,"name":"café"}\n'.encode("utf-8"),
            "ndj_trunc.ndjson": b'{"id":',
            "arrow_utf8.arrow": arrow_utf8,
            "arrow_multi_batch.arrow": arrow_multi_batch,
            "arrow_neg_bodylen.arrow": build_arrow_neg_bodylen(),
            "arrow_short_bufs.arrow": build_arrow_short_bufs(),
            "pq_utf8.parquet": pq_utf8,
            "pq_multi_rg.parquet": pq_multi_rg,
            "pq_snappy.parquet": pq_snappy,
            "pq_dict.parquet": pq_dict,
            "pq_ovf_ftlen.parquet": build_parquet_overflow_ftlen(),
            "pq_rle_zero.parquet": build_parquet_rle_zero_bitpack(),
        }
        for name, content in files.items():
            (data_dir / name).write_bytes(content)

        # Controls
        rc, out, err = run_bin(bin_path, ["controls"], data_dir)
        print(f"CONTROLS rc={rc} out={out!r} err={err[:200]!r}")
        for line in out.splitlines():
            if line.startswith("PASS:"):
                controls_ok.append(line)
            elif line.startswith("FAIL:"):
                findings.append(f"control failed: {line}")

        # CSV tests
        for mode, fname, expect in [
            ("unclosed", "csv_unclosed.csv", "REJECTED"),
            ("embedded_nl", "csv_embedded_nl.csv", "ROWS:1"),
            ("ragged", "csv_ragged.csv", "REJECTED"),
            ("ovf", "csv_i64_overflow.csv", "REJECTED"),
            ("utf8", "csv_utf8.csv", "OK:wrote"),
            ("stream_mem", "csv_utf8.csv", "PASS:"),
        ]:
            rc, out, err = run_bin(bin_path, ["csv", mode, fname], data_dir)
            print(f"CSV[{mode}] rc={rc} out={out!r} err={err[:160]!r}")
            if rc != 0:
                findings.append(f"CSV[{mode}] crashed rc={rc}: {err[:160]}")
            elif not out.startswith(expect):
                findings.append(f"CSV[{mode}] expected {expect}, got {out!r}")

        # CSV float precision
        rc, out, err = run_bin(bin_path, ["csv_float"], data_dir)
        if rc == 0 and (data_dir / "out_csv_float.txt").exists():
            txt = (data_dir / "out_csv_float.txt").read_text(encoding="utf-8")
            print(f"CSV_FLOAT: {txt!r}")
            if "1.23456789" not in txt or "0.00001" not in txt:
                findings.append(f"write_csv_frame truncates Float64 precision to 4 decimals: {txt.strip()!r}")

        # NDJSON tests
        for mode, fname, expect in [
            ("trailing", "ndj_trailing.ndjson", "REJECTED"),
            ("dupkey", "ndj_dupkey.ndjson", "REJECTED"),
            ("stream_dup", "ndj_dupkey.ndjson", "REJECTED"),
            ("trailcomma", "ndj_trailcomma.ndjson", "REJECTED"),
            ("typemismatch", "ndj_typemismatch.ndjson", "REJECTED"),
            ("utf8", "ndj_utf8.ndjson", "OK:wrote"),
        ]:
            rc, out, err = run_bin(bin_path, ["ndjson", mode, fname], data_dir)
            print(f"NDJSON[{mode}] rc={rc} out={out!r} err={err[:160]!r}")
            if rc != 0:
                findings.append(f"NDJSON[{mode}] crashed rc={rc}: {err[:160]}")
            elif not out.startswith(expect):
                findings.append(f"NDJSON[{mode}] expected {expect}, got {out!r}")

        rc, out, err = run_bin(bin_path, ["ndjson_trunc", "ndj_trunc.ndjson"], data_dir)
        print(f"NDJSON[trunc] rc={rc} out={out!r} err={err[:160]!r}")
        if rc != 0 or not out.startswith("REJECTED"):
            findings.append(f"NDJSON[trunc] rc={rc} out={out!r} err={err[:160]!r}")

        # Arrow IPC tests
        for mode, fname, expect in [
            ("utf8", "arrow_utf8.arrow", "OK:wrote"),
            ("rows", "arrow_multi_batch.arrow", "ROWS:5"),
            ("neg", "arrow_neg_bodylen.arrow", "REJECTED"),
            ("short", "arrow_short_bufs.arrow", "REJECTED"),
        ]:
            rc, out, err = run_bin(bin_path, ["arrow", mode, fname], data_dir)
            print(f"ARROW[{mode}] rc={rc} out={out!r} err={err[:160]!r}")
            if rc != 0:
                findings.append(f"ARROW[{mode}] crashed rc={rc}: {err[:160]}")
            elif not out.startswith(expect):
                findings.append(f"ARROW[{mode}] expected {expect}, got {out!r}")

        # Parquet tests
        for mode, fname, expect in [
            ("utf8", "pq_utf8.parquet", "OK:wrote"),
            ("rows", "pq_multi_rg.parquet", "ROWS:5"),
            ("snappy", "pq_snappy.parquet", "REJECTED"),
            ("dict", "pq_dict.parquet", "REJECTED"),
            ("ovf", "pq_ovf_ftlen.parquet", "REJECTED"),
            ("rle_zero", "pq_rle_zero.parquet", "REJECTED"),
        ]:
            rc, out, err = run_bin(bin_path, ["parquet", mode, fname], data_dir, timeout=6)
            print(f"PARQUET[{mode}] rc={rc} out={out!r} err={err[:160]!r}")
            if rc == -99:
                findings.append(f"PARQUET[{mode}] HUNG ({err})")
            elif rc != 0:
                findings.append(f"PARQUET[{mode}] crashed rc={rc}: {err[:160]}")
            elif mode == "rows" and out == "ROWS:2":
                findings.append("PARQUET[multi_rg] SILENT DATA LOSS: dropped 3 of 5 rows (only read row group 0)")
            elif mode == "rows" and out != "ROWS:5" and not out.startswith("REJECTED"):
                findings.append(f"PARQUET[multi_rg] unexpected: {out!r}")
            elif mode != "rows" and not out.startswith(expect):
                findings.append(f"PARQUET[{mode}] expected {expect}, got {out!r}")

        # Check UTF-8 round-trip byte integrity across all 4 adapters + SVG + JSON
        expected_cafe = "café".encode("utf-8")
        for label, fname in [
            ("CSV", "out_csv_utf8.txt"),
            ("NDJSON", "out_ndj_utf8.txt"),
            ("Arrow", "out_arrow_utf8.txt"),
            ("Parquet", "out_pq_utf8.txt"),
        ]:
            p = data_dir / fname
            if p.exists():
                got = p.read_bytes()
                if got == expected_cafe:
                    controls_ok.append(f"UTF8:{label}")
                else:
                    findings.append(f"{label} corrupted UTF-8 bytes: expected {expected_cafe!r}, got {got!r}")

        # Ops type mismatch panics
        for cmd in ("groupby_sum_utf8", "window_runningsum_utf8"):
            rc, out, err = run_bin(bin_path, [cmd], data_dir)
            print(f"OPS[{cmd}] rc={rc} out={out!r} err={err[:160]!r}")
            if rc != 0 or not out.startswith("REJECTED"):
                findings.append(f"OPS[{cmd}] rc={rc} out={out!r} err={err[:160]!r}")

        # SVG escaping + UTF-8 + NaN
        rc, out, err = run_bin(bin_path, ["svg_escape"], data_dir)
        if rc == 0 and (data_dir / "out_chart.svg").exists():
            raw_svg = (data_dir / "out_chart.svg").read_bytes()
            if b"<script>" in raw_svg:
                findings.append("SVG emitted unescaped <script>")
            if expected_cafe not in raw_svg:
                findings.append(f"SVG corrupted UTF-8: {raw_svg[:180]!r}")
            try:
                ET.fromstring(raw_svg.decode("utf-8"))
                controls_ok.append("SVG:valid_xml")
            except Exception as exc:
                findings.append(f"SVG invalid XML: {exc}")

        rc, out, err = run_bin(bin_path, ["svg_nan"], data_dir)
        print(f"SVG[nan] rc={rc} out={out!r} err={err[:160]!r}")
        if rc != 0:
            findings.append(f"SVG[nan] crashed rc={rc}: {err[:160]}")

        # Plan JSON control char + UTF-8
        rc, out, err = run_bin(bin_path, ["plan_json"], data_dir)
        if rc == 0 and (data_dir / "out_plan.json").exists():
            raw_pl = (data_dir / "out_plan.json").read_bytes()
            if expected_cafe not in raw_pl:
                findings.append(f"plan_report_to_json corrupted UTF-8: {raw_pl!r}")
            try:
                json.loads(raw_pl.decode("utf-8"))
                controls_ok.append("PLAN_JSON:valid")
            except Exception as exc:
                findings.append(f"plan_report_to_json produced invalid JSON (unescaped ctrl char): {exc}")

        # slime_nb.py persist_preamble & script extra_args
        nb_file = work / "adv_nb.slime-nb.json"
        nb_out = work / "adv_nb_out.json"
        nb_file.write_text(
            json.dumps({
                "format": "slime-notebook-v1",
                "cells": [
                    {"id": "p0", "type": "code", "persist_preamble": True, "source": 'fn helper() -> i64 { 42i64 }\npub fn main() uses { Console } { if helper() == 42i64 { println("P0") } }'},
                    {"id": "c1", "type": "code", "source": "fn use_helper() -> i64 { helper() }"},
                ],
            }),
            encoding="utf-8",
        )
        nb_proc = subprocess.run(
            [sys.executable, "-B", str(df_dir / "notebook" / "slime_nb.py"), str(slime_bin), "notebook", str(nb_file), str(nb_out), str(df_dir)],
            capture_output=True, text=True, timeout=30,
        )
        if nb_proc.returncode != 0:
            findings.append(f"slime_nb.py persist_preamble duplicates cell into preamble+body: rc={nb_proc.returncode}")

        scr_file = work / "adv_script.slime"
        scr_file.write_text('pub fn main() uses { Console } { println("OK") }\n', encoding="utf-8")
        scr_proc = subprocess.run(
            [sys.executable, "-B", str(df_dir / "notebook" / "slime_nb.py"), str(slime_bin), "script", str(scr_file), str(df_dir), "--backend", "vm"],
            capture_output=True, text=True, timeout=30,
        )
        if scr_proc.returncode != 0:
            findings.append(f"slime_nb.py script mode extra_args failed: {scr_proc.stderr.strip()[:160]}")

    print("\n=== SUMMARY ===")
    print(f"controls_ok={len(controls_ok)}: {controls_ok}")
    print(f"findings={len(findings)}:")
    for f in findings:
        print(f"  - {f}")
    return 0 if not findings else 1


if __name__ == "__main__":
    raise SystemExit(main())
