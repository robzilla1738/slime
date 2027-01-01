#!/usr/bin/env python3
"""Blind adversarial review tests for Wave 1F (PR #558: Y06/D09/X05).

Written by reviewer-aspen (helium-aspen) before reading the author's new tests
(prove_y06.py, test_w1f_d09.py, transforms.test.mjs).
Lives outside packages/* so committed slime.lock files stay untouched.
"""

from __future__ import annotations

import gzip
import json
import os
import struct
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[3]
SLIME_BIN = Path(os.environ.get("SLIME_BIN", "slime"))
DF_CLI = Path(os.environ.get("DF_CLI", ""))
MEDIA_CLI = Path(os.environ.get("MEDIA_CLI", ""))
SCENE_3D_DIR = REPO_ROOT / "packages/scene_3d"


# ---------- Minimal Thrift Compact Protocol + Parquet v1 builder ----------

def tc_varint(n: int) -> bytes:
    assert n >= 0
    out = bytearray()
    while True:
        b = n & 0x7F
        n >>= 7
        if n:
            out.append(b | 0x80)
        else:
            out.append(b)
            return bytes(out)


def tc_zigzag(n: int) -> bytes:
    z = (n << 1) if n >= 0 else ((-n) << 1) - 1
    return tc_varint(z)


class ThriftStruct:
    def __init__(self) -> None:
        self.buf = bytearray()
        self.prev = 0

    def _hdr(self, fid: int, ty: int) -> None:
        delta = fid - self.prev
        if 0 < delta <= 15:
            self.buf.append((delta << 4) | ty)
        else:
            self.buf.append(ty)
            self.buf.extend(tc_zigzag(fid))
        self.prev = fid

    def i32(self, fid: int, v: int) -> None:
        self._hdr(fid, 5)
        self.buf.extend(tc_zigzag(v))

    def i64(self, fid: int, v: int) -> None:
        self._hdr(fid, 6)
        self.buf.extend(tc_zigzag(v))

    def binary(self, fid: int, b: bytes) -> None:
        self._hdr(fid, 8)
        self.buf.extend(tc_varint(len(b)))
        self.buf.extend(b)

    def struct(self, fid: int, inner: bytes) -> None:
        self._hdr(fid, 12)
        self.buf.extend(inner)

    def list_struct(self, fid: int, items: list[bytes]) -> None:
        self._hdr(fid, 9)
        if len(items) < 15:
            self.buf.append((len(items) << 4) | 12)
        else:
            self.buf.append(0xF0 | 12)
            self.buf.extend(tc_varint(len(items)))
        for it in items:
            self.buf.extend(it)

    def finish(self) -> bytes:
        self.buf.append(0)
        return bytes(self.buf)


def rle_def_all_valid(n: int) -> bytes:
    if n == 0:
        return struct.pack("<I", 0)
    # RLE run of value 1 repeated n times
    enc = tc_varint(n << 1) + bytes([1])
    return struct.pack("<I", len(enc)) + enc


def snappy_raw_literal(payload: bytes) -> bytes:
    n = len(payload)
    out = bytearray(tc_varint(n))
    if n == 0:
        return bytes(out)
    assert n <= 60
    out.append((n - 1) << 2)
    out.extend(payload)
    return bytes(out)


def build_data_page(
    body_uncomp: bytes,
    pg_rows: int,
    *,
    codec: int = 0,
    encoding: int = 0,
    override_uncomp_sz: int | None = None,
    override_body: bytes | None = None,
) -> bytes:
    if override_body is not None:
        comp = override_body
    elif codec == 0:
        comp = body_uncomp
    elif codec == 1:
        comp = snappy_raw_literal(body_uncomp)
    elif codec == 2:
        comp = gzip.compress(body_uncomp)
    else:
        raise ValueError(codec)
    dph = ThriftStruct()
    dph.i32(1, pg_rows)
    dph.i32(2, encoding)
    dph.i32(3, 3)  # RLE def
    dph.i32(4, 3)  # RLE rep
    ph = ThriftStruct()
    ph.i32(1, 0)  # DATA_PAGE
    ph.i32(2, len(body_uncomp) if override_uncomp_sz is None else override_uncomp_sz)
    ph.i32(3, len(comp))
    ph.struct(5, dph.finish())
    return ph.finish() + comp


def build_dict_page(dict_body: bytes, num_vals: int, *, codec: int = 0) -> bytes:
    if codec == 0:
        comp = dict_body
    elif codec == 1:
        comp = snappy_raw_literal(dict_body)
    elif codec == 2:
        comp = gzip.compress(dict_body)
    else:
        raise ValueError(codec)
    dh = ThriftStruct()
    dh.i32(1, num_vals)
    dh.i32(2, 0)  # PLAIN
    ph = ThriftStruct()
    ph.i32(1, 2)  # DICTIONARY_PAGE
    ph.i32(2, len(dict_body))
    ph.i32(3, len(comp))
    ph.struct(7, dh.finish())
    return ph.finish() + comp


def build_parquet(
    schema_cols: list[tuple[str, int]],
    row_groups: list[tuple[int, list[dict]]],
) -> bytes:
    """schema_cols: [(name, parquet_ptype)] where ptype 2=INT64, 6=BYTE_ARRAY/UTF8.
    row_groups: [(num_rows, [chunk_dict, ...])]
      chunk_dict: {"codec": int, "data_bytes": bytes, "dict_bytes": bytes|None, "comp_size": int|None}
    """
    out = bytearray(b"PAR1")
    rg_msgs = []
    for num_rows, chunks in row_groups:
        chunk_msgs = []
        for idx, ch in enumerate(chunks):
            dict_off = None
            if ch.get("dict_bytes") is not None:
                dict_off = len(out)
                out.extend(ch["dict_bytes"])
            data_off = len(out)
            out.extend(ch["data_bytes"])
            real_comp_sz = len(ch["data_bytes"]) + (len(ch["dict_bytes"]) if ch.get("dict_bytes") else 0)
            cm = ThriftStruct()
            cm.i32(1, schema_cols[idx][1])
            cm.i32(4, ch.get("codec", 0))
            cm.i64(7, real_comp_sz if ch.get("comp_size") is None else ch["comp_size"])
            cm.i64(9, data_off)
            if dict_off is not None:
                cm.i64(11, dict_off)
            cc = ThriftStruct()
            cc.i64(2, dict_off if dict_off is not None else data_off)
            cc.struct(3, cm.finish())
            chunk_msgs.append(cc.finish())
        rg = ThriftStruct()
        rg.list_struct(1, chunk_msgs)
        rg.i64(3, num_rows)
        rg_msgs.append(rg.finish())

    # Schema: root + columns
    s_root = ThriftStruct()
    s_root.binary(4, b"schema")
    s_root.i32(5, len(schema_cols))
    schema_elems = [s_root.finish()]
    for name, ptype in schema_cols:
        se = ThriftStruct()
        se.i32(1, ptype)
        se.i32(3, 1)  # OPTIONAL
        se.binary(4, name.encode("utf-8"))
        schema_elems.append(se.finish())

    fm = ThriftStruct()
    fm.i32(1, 1)
    fm.list_struct(2, schema_elems)
    fm.i64(3, sum(n for n, _ in row_groups))
    fm.list_struct(4, rg_msgs)
    ft = fm.finish()
    out.extend(ft)
    out.extend(struct.pack("<I", len(ft)))
    out.extend(b"PAR1")
    return bytes(out)


def encode_utf8_plain(vals: list[str]) -> bytes:
    b = bytearray()
    for s in vals:
        sb = s.encode("utf-8")
        b.extend(struct.pack("<I", len(sb)))
        b.extend(sb)
    return bytes(b)


def encode_i64_plain(vals: list[int]) -> bytes:
    return b"".join(struct.pack("<q", v) for v in vals)


def encode_dict_indices_rle(indices: list[int], bit_width: int = 8) -> bytes:
    out = bytearray([bit_width])
    for idx in indices:
        out.extend(tc_varint(1 << 1))  # run of 1
        out.extend(idx.to_bytes((bit_width + 7) // 8, "little"))
    return bytes(out)


# ---------- Minimal SFNT + GSUB LookupType 4 Format 1 builder ----------

def build_sfnt_with_gsub(gsub_bytes: bytes) -> bytes:
    pad = (4 - (len(gsub_bytes) % 4)) % 4
    padded = gsub_bytes + (b"\x00" * pad)
    header = struct.pack(">IHHHH", 0x00010000, 1, 16, 0, 0)
    entry = struct.pack(">4sIII", b"GSUB", 0, 12 + 16, len(gsub_bytes))
    return header + entry + padded


def build_valid_gsub_liga(comp_gids: list[int], lig_gid: int, *, override_comp_cnt: int | None = None, lset_rel_override: int | None = None) -> bytes:
    # Layout:
    #   0: GSUB header (10 B): major=1, minor=0, scriptList=10, featureList=12, lookupList=14
    #  10: ScriptList (2 B: count=0)
    #  12: FeatureList (2 B: count=0)
    #  14: LookupList (4 B: count=1, lookupOff[0]=4 -> 18)
    #  18: Lookup (8 B: type=4, flag=0, subCount=1, subOff[0]=8 -> 26)
    #  26: LigatureSubstFormat1 (8 B: fmt=1, covOff=8->34, setCount=1, setOff[0]=14->40)
    #  34: CoverageFormat1 (6 B: fmt=1, count=1, glyph[0]=comp_gids[0])
    #  40: LigatureSet (4 B: ligCount=1, ligOff[0]=4->44)
    #  44: Ligature table (4 + 2*(len-1)): ligGlyph, compCount, tail...
    hdr = struct.pack(">HHHHH", 1, 0, 10, 12, 14)
    sl = struct.pack(">H", 0)
    fl = struct.pack(">H", 0)
    ll = struct.pack(">HH", 1, 4)
    lk = struct.pack(">HHHH", 4, 0, 1, 8)
    lset_rel = 14 if lset_rel_override is None else lset_rel_override
    sub = struct.pack(">HHHH", 1, 8, 1, lset_rel)
    cov = struct.pack(">HHH", 1, 1, comp_gids[0])
    lset = struct.pack(">HH", 1, 4)
    comp_cnt = len(comp_gids) if override_comp_cnt is None else override_comp_cnt
    lig = struct.pack(">HH", lig_gid, comp_cnt) + b"".join(struct.pack(">H", g) for g in comp_gids[1:])
    return hdr + sl + fl + ll + lk + sub + cov + lset + lig


class W1FAdversarialTests(unittest.TestCase):
    def _run_df(self, cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
        if not DF_CLI.is_file():
            self.skipTest("DF_CLI not set")
        env = os.environ.copy()
        env["SLIME_GRANT_FS_ROOT"] = str(cwd)
        return subprocess.run([str(DF_CLI), *args], cwd=cwd, env=env, capture_output=True, text=True)

    def _run_media(self, cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
        if not MEDIA_CLI.is_file():
            self.skipTest("MEDIA_CLI not set")
        env = os.environ.copy()
        env["SLIME_GRANT_FS_ROOT"] = str(cwd)
        return subprocess.run([str(MEDIA_CLI), *args], cwd=cwd, env=env, capture_output=True, text=True)

    # ---------- Y06: Parquet codecs / dict / streaming ----------

    def test_y06_baseline_parquet_and_uncompressed_rejects_codecs_and_dict(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            k_body = rle_def_all_valid(2) + encode_utf8_plain(["a", "b"])
            v_body = rle_def_all_valid(2) + encode_i64_plain([10, 20])
            # Control: uncompressed
            plain_pq = build_parquet([("k", 6), ("v", 2)], [(2, [
                {"codec": 0, "data_bytes": build_data_page(k_body, 2, codec=0)},
                {"codec": 0, "data_bytes": build_data_page(v_body, 2, codec=0)},
            ])])
            p_plain = d / "plain.parquet"
            p_plain.write_bytes(plain_pq)
            out_tsv = d / "out.tsv"
            r = self._run_df(d, "parquet-read", p_plain.name, out_tsv.name)
            self.assertEqual(r.returncode, 0, r.stderr)
            r2 = self._run_df(d, "parquet-read-any", p_plain.name, out_tsv.name)
            self.assertEqual(r2.returncode, 0, r2.stderr)

            # Snappy, GZIP, and Dict (uncompressed) must be rejected by read_parquet_uncompressed
            for name, codec in [("snappy", 1), ("gzip", 2)]:
                pq = build_parquet([("k", 6), ("v", 2)], [(2, [
                    {"codec": codec, "data_bytes": build_data_page(k_body, 2, codec=codec)},
                    {"codec": codec, "data_bytes": build_data_page(v_body, 2, codec=codec)},
                ])])
                pf = d / f"{name}.parquet"
                pf.write_bytes(pq)
                ru = self._run_df(d, "parquet-read", pf.name, out_tsv.name)
                self.assertNotEqual(ru.returncode, 0, f"read_parquet_uncompressed accepted {name}!")
                ra = self._run_df(d, "parquet-read-any", pf.name, out_tsv.name)
                self.assertEqual(ra.returncode, 0, f"read_parquet failed {name}: {ra.stderr}")

            # Dictionary-encoded uncompressed must be rejected by read_parquet_uncompressed
            d_page = build_dict_page(encode_utf8_plain(["a", "b"]), 2, codec=0)
            dd_body = rle_def_all_valid(2) + encode_dict_indices_rle([0, 1], 8)
            pq_dict = build_parquet([("k", 6), ("v", 2)], [(2, [
                {"codec": 0, "dict_bytes": d_page, "data_bytes": build_data_page(dd_body, 2, codec=0, encoding=8)},
                {"codec": 0, "data_bytes": build_data_page(v_body, 2, codec=0)},
            ])])
            p_dict = d / "dict.parquet"
            p_dict.write_bytes(pq_dict)
            self.assertNotEqual(self._run_df(d, "parquet-read", p_dict.name, out_tsv.name).returncode, 0,
                                "read_parquet_uncompressed accepted dictionary encoding!")
            self.assertEqual(self._run_df(d, "parquet-read-any", p_dict.name, out_tsv.name).returncode, 0)

    def test_y06_snappy_gzip_dict_corruption_and_bombs(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            out_tsv = d / "out.tsv"
            v_ok = build_data_page(rle_def_all_valid(2) + encode_i64_plain([1, 2]), 2, codec=0)
            cases = {
                "snappy_bad_varint": (1, build_data_page(b"x" * 10, 2, override_uncomp_sz=10, override_body=b"\x80" * 12)),
                "snappy_shift63_overflow": (1, build_data_page(b"", 2, override_uncomp_sz=0, override_body=(b"\x80" * 9) + b"\x02")),
                "snappy_off_zero": (1, build_data_page(b"abcd", 2, override_uncomp_sz=4, override_body=bytes([4, 0x00, 65, 0x01, 0x00]))),
                "snappy_off_oob": (1, build_data_page(b"abcd", 2, override_uncomp_sz=4, override_body=bytes([4, 0x00, 65, 0x01, 0x05]))),
                "snappy_bomb": (1, build_data_page(b"a" * 16, 2, override_uncomp_sz=16, override_body=tc_varint(10000) + bytes([0x00, 65]))),
                "gzip_bomb": (2, build_data_page(b"a" * 16, 2, override_uncomp_sz=16, override_body=gzip.compress(b"A" * 4096))),
            }
            for name, (codec, k_page) in cases.items():
                pq = build_parquet([("k", 6), ("v", 2)], [(2, [
                    {"codec": codec, "data_bytes": k_page},
                    {"codec": 0, "data_bytes": v_ok},
                ])])
                pf = d / f"{name}.parquet"
                pf.write_bytes(pq)
                r = self._run_df(d, "parquet-read-any", pf.name, out_tsv.name)
                self.assertGreater(r.returncode, 0, f"{name}: expected clean Err (rc>0), got rc={r.returncode} out={r.stdout} err={r.stderr}")

            # OOB dictionary index (dict has 1 entry, index=5)
            d_page = build_dict_page(encode_utf8_plain(["only"]), 1, codec=0)
            bad_idx = rle_def_all_valid(2) + encode_dict_indices_rle([0, 5], 8)
            pq_oob = build_parquet([("k", 6), ("v", 2)], [(2, [
                {"codec": 0, "dict_bytes": d_page, "data_bytes": build_data_page(bad_idx, 2, codec=0, encoding=8)},
                {"codec": 0, "data_bytes": v_ok},
            ])])
            p_oob = d / "dict_oob.parquet"
            p_oob.write_bytes(pq_oob)
            r = self._run_df(d, "parquet-read-any", p_oob.name, out_tsv.name)
            self.assertGreater(r.returncode, 0, f"dict_oob accepted or trapped: rc={r.returncode} {r.stderr}")

            # Missing dictionary page
            pq_nodict = build_parquet([("k", 6), ("v", 2)], [(2, [
                {"codec": 0, "data_bytes": build_data_page(bad_idx, 2, codec=0, encoding=8)},
                {"codec": 0, "data_bytes": v_ok},
            ])])
            p_nodict = d / "dict_missing.parquet"
            p_nodict.write_bytes(pq_nodict)
            r = self._run_df(d, "parquet-read-any", p_nodict.name, out_tsv.name)
            self.assertGreater(r.returncode, 0, f"dict_missing accepted or trapped: rc={r.returncode} {r.stderr}")

    def test_y06_stream_parquet_attacks_and_empty_rg(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            # Empty RG 0 + valid RG 1
            k_body = rle_def_all_valid(2) + encode_utf8_plain(["x", "x"])
            v_body = rle_def_all_valid(2) + encode_i64_plain([3, 7])
            pq_empty = build_parquet([("k", 6), ("v", 2)], [
                (0, [
                    {"codec": 0, "data_bytes": b""},
                    {"codec": 0, "data_bytes": b""},
                ]),
                (2, [
                    {"codec": 0, "data_bytes": build_data_page(k_body, 2)},
                    {"codec": 0, "data_bytes": build_data_page(v_body, 2)},
                ]),
            ])
            pe = d / "empty_rg.parquet"
            pe.write_bytes(pq_empty)
            r = self._run_df(d, "stream-parquet", pe.name, "k", "v", "1024")
            self.assertEqual(r.returncode, 0, f"empty RG failed: {r.stderr}")

            # Corrupted page header in streaming
            pq_bad = build_parquet([("k", 6), ("v", 2)], [(2, [
                {"codec": 0, "data_bytes": b"\xFF\xFF\xFF"},
                {"codec": 0, "data_bytes": build_data_page(v_body, 2)},
            ])])
            pb = d / "corrupt_rg.parquet"
            pb.write_bytes(pq_bad)
            r = self._run_df(d, "stream-parquet", pb.name, "k", "v", "1024")
            self.assertGreater(r.returncode, 0, f"corrupt RG failed to return Err: rc={r.returncode}")

            # Attack 1: footer total_compressed_size lies (says 8, real page > 200 bytes) with max_rg_bytes=64
            with self.subTest("footer_lie_bypass"):
                big_k = rle_def_all_valid(2) + encode_utf8_plain(["A" * 120, "B" * 120])
                pq_lie = build_parquet([("k", 6), ("v", 2)], [(2, [
                    {"codec": 0, "data_bytes": build_data_page(big_k, 2), "comp_size": 8},
                    {"codec": 0, "data_bytes": build_data_page(v_body, 2), "comp_size": 8},
                ])])
                pl = d / "footer_lie.parquet"
                pl.write_bytes(pq_lie)
                r = self._run_df(d, "stream-parquet", pl.name, "k", "v", "64")
                self.assertGreater(r.returncode, 0, f"stream_parquet bypassed max_rg_bytes=64 via lying footer comp_size! stdout={r.stdout}")

            # Attack 2: footer total_compressed_size integer overflow (2 * 2^62)
            with self.subTest("comp_size_overflow"):
                pq_ovf = build_parquet([("k", 6), ("v", 2)], [(2, [
                    {"codec": 0, "data_bytes": build_data_page(k_body, 2), "comp_size": 1 << 62},
                    {"codec": 0, "data_bytes": build_data_page(v_body, 2), "comp_size": 1 << 62},
                ])])
                po = d / "comp_ovf.parquet"
                po.write_bytes(pq_ovf)
                r = self._run_df(d, "stream-parquet", po.name, "k", "v", "1024")
                self.assertGreater(r.returncode, 0, f"stream_parquet overflowed/trapped (rc={r.returncode}) instead of clean MemoryLimit Err! stderr={r.stderr}")

            # Attack 3: pg_rows (3) > target_rows (2) on both columns
            with self.subTest("pg_rows_exceed_target_rows"):
                k3 = rle_def_all_valid(3) + encode_utf8_plain(["a", "b", "c"])
                v3 = rle_def_all_valid(3) + encode_i64_plain([1, 2, 3])
                pq_extra = build_parquet([("k", 6), ("v", 2)], [(2, [
                    {"codec": 0, "data_bytes": build_data_page(k3, 3)},
                    {"codec": 0, "data_bytes": build_data_page(v3, 3)},
                ])])
                px = d / "pg_rows_exceed.parquet"
                px.write_bytes(pq_extra)
                out_tsv = d / "extra.tsv"
                r = self._run_df(d, "parquet-read-any", px.name, out_tsv.name)
                self.assertGreater(r.returncode, 0, f"read_parquet accepted pg_rows=3 for target_rows=2! tsv={out_tsv.read_text() if out_tsv.exists() else ''}")

    # ---------- D09: GSUB LookupType 4 & SVG style/clipPath/filter ----------

    def test_d09_gsub_ligature_and_adversarial(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            # Control
            ok_font = d / "ok.ttf"
            ok_font.write_bytes(build_sfnt_with_gsub(build_valid_gsub_liga([10, 11], 99)))
            r = self._run_media(d, "font-gsub-liga", ok_font.name, "10", "11", "12")
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), "OK 99 12")

            # Truncated GSUB
            tr_font = d / "trunc.ttf"
            tr_font.write_bytes(build_sfnt_with_gsub(b"\x00\x01\x00\x00\x00\x00"))
            self.assertGreater(self._run_media(d, "font-gsub-liga", tr_font.name, "10", "11").returncode, 0)

            # component_count == 0
            z_font = d / "zero.ttf"
            z_font.write_bytes(build_sfnt_with_gsub(build_valid_gsub_liga([10, 11], 99, override_comp_cnt=0)))
            self.assertGreater(self._run_media(d, "font-gsub-liga", z_font.name, "10", "11").returncode, 0)

            # OOB LigatureSet offset
            oob_font = d / "oob.ttf"
            oob_font.write_bytes(build_sfnt_with_gsub(build_valid_gsub_liga([10, 11], 99, lset_rel_override=0xFFF0)))
            self.assertGreater(self._run_media(d, "font-gsub-liga", oob_font.name, "10", "11").returncode, 0)

    def test_d09_svg_style_clip_filter_adversarial(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            d = Path(td)
            out_png = d / "out.png"

            # Control: style class + clipPath
            ctrl = d / "ctrl.svg"
            ctrl.write_text(
                '<svg width="16" height="16"><defs>'
                '<style>.hot { fill: red; }</style>'
                '<clipPath id="c"><rect x="0" y="0" width="8" height="8"/></clipPath>'
                '</defs><rect class="hot" x="0" y="0" width="16" height="16" clip-path="url(#c)"/></svg>'
            )
            r = self._run_media(d, "svg-render", ctrl.name, out_png.name)
            self.assertEqual(r.returncode, 0, r.stderr)

            # Security / syntax rejections
            bad_svgs = {
                "css_url_http": '<svg width="8" height="8"><style>rect { fill: url(http://evil.example/x); }</style><rect width="8" height="8"/></svg>',
                "css_import": '<svg width="8" height="8"><style>@import "x.css";</style></svg>',
                "css_expression": '<svg width="8" height="8"><style>rect { fill: expression(alert(1)); }</style></svg>',
                "css_comment": '<svg width="8" height="8"><style>/* comment */ rect { fill: red; }</style></svg>',
                "css_unclosed_brace": '<svg width="8" height="8"><style>rect { fill: red;</style></svg>',
                "blur_nan": '<svg width="8" height="8"><defs><filter id="f"><feGaussianBlur stdDeviation="NaN"/></filter></defs><rect width="8" height="8" filter="url(#f)"/></svg>',
                "blur_neg": '<svg width="8" height="8"><defs><filter id="f"><feGaussianBlur stdDeviation="-1"/></filter></defs><rect width="8" height="8" filter="url(#f)"/></svg>',
                "blur_huge": '<svg width="8" height="8"><defs><filter id="f"><feGaussianBlur stdDeviation="1e9"/></filter></defs><rect width="8" height="8" filter="url(#f)"/></svg>',
                "blur_neg_then_pos": '<svg width="8" height="8"><defs><filter id="f"><feGaussianBlur stdDeviation="-1 2"/></filter></defs><rect width="8" height="8" filter="url(#f)"/></svg>',
                "blur_pos_then_nan": '<svg width="8" height="8"><defs><filter id="f"><feGaussianBlur stdDeviation="2 NaN"/></filter></defs><rect width="8" height="8" filter="url(#f)"/></svg>',
                "clip_circle_neg_r": '<svg width="16" height="16"><defs><clipPath id="c"><circle cx="8" cy="8" r="-5"/></clipPath></defs><rect width="16" height="16" fill="red" clip-path="url(#c)"/></svg>',
                "saturate_neg": '<svg width="8" height="8"><defs><filter id="f"><feColorMatrix type="saturate" values="-1"/></filter></defs><rect width="8" height="8" fill="red" filter="url(#f)"/></svg>',
            }
            for name, svg_txt in bad_svgs.items():
                with self.subTest(svg=name):
                    sf = d / f"{name}.svg"
                    sf.write_text(svg_txt)
                    r = self._run_media(d, "svg-render", sf.name, out_png.name)
                    self.assertGreater(r.returncode, 0, f"SVG {name}: expected rejection (rc>0), got rc={r.returncode} out={r.stdout} err={r.stderr}")

    # ---------- X05: JS vs Slime parity & adversarial inputs ----------

    def test_x05_js_adversarial_and_slime_cross_check(self) -> None:
        js = f"""
import assert from "node:assert/strict";
import {{
  quatIdentity, quatNormalize, quatFromAxisAngle, quatRotateVec3,
  stepRigidBody, skinLinearBlend,
}} from "{(SCENE_3D_DIR / 'transforms.mjs').as_uri()}";

// Zero-length & NaN rejected in JS
assert.throws(() => quatNormalize([0, 0, 0, 0]));
assert.throws(() => quatNormalize([NaN, 0, 0, 1]));
assert.throws(() => quatFromAxisAngle([NaN, 0, 0], 1));
assert.throws(() => stepRigidBody({{ pos:[0,0,0], vel:[0,0,0], rot:[0,0,0,1], angVel:[0,0,0] }}, -1));
assert.throws(() => skinLinearBlend([1,0,0], [{{rot:[0,0,0,1], pos:[0,0,0], scale:1}}], [0.5], [0]));
assert.throws(() => skinLinearBlend([1,0,0], [{{rot:[0,0,0,1], pos:[0,0,0], scale:1}}], [1.0], [1]));
assert.throws(() => skinLinearBlend([1,0,0], [{{rot:[0,0,0,1], pos:[0,0,0], scale:1}}], [-1,2], [0,0]));

// Normal reference values for Slime parity
const q = quatFromAxisAngle([0, 0, 1], 1.5707963);
const rv = quatRotateVec3(q, [1, 2, 3]);
const big = quatFromAxisAngle([1e20, 0, 0], 1.0);
console.log(JSON.stringify({{ q, rv, big }}));
"""
        proc = subprocess.run(["node", "--input-type=module", "-e", js], capture_output=True, text=True)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        js_res = json.loads(proc.stdout)

        # Cross-check Slime behavior via a temp package importing scene_3d
        with tempfile.TemporaryDirectory() as td:
            pkg = Path(td)
            (pkg / "src").mkdir()
            (pkg / "slime.toml").write_text(
                f'[package]\nname = "x05_probe"\nversion = "0.1.0"\nedition = "2026"\n\n'
                f'[dependencies]\nscene_3d = {{ path = "{SCENE_3D_DIR.as_posix()}" }}\n'
            )
            (pkg / "src/main.slime").write_text("""
use scene_3d.{Vec3f, Quat, JointTransform, RigidBody, quat_normalize, quat_from_axis_angle, quat_rotate_vec3, step_rigid_body, lbs_skin_point}

pub fn main() uses { Console } {
    let q = quat_from_axis_angle(Vec3f { x: 0.0f32, y: 0.0f32, z: 1.0f32 }, 1.5707963f32)
    let rv = quat_rotate_vec3(q, Vec3f { x: 1.0f32, y: 2.0f32, z: 3.0f32 })
    let big = quat_from_axis_angle(Vec3f { x: 1e20f32, y: 0.0f32, z: 0.0f32 }, 1.0f32)
    let zq = quat_normalize(Quat { x: 0.0f32, y: 0.0f32, z: 0.0f32, w: 0.0f32 })
    let j = JointTransform { rot: Quat { x: 0.0f32, y: 0.0f32, z: 0.0f32, w: 1.0f32 }, pos: Vec3f { x: 1.0f32, y: 0.0f32, z: 0.0f32 }, scale: 1.0f32 }
    let bad_w_err = match lbs_skin_point(Vec3f { x: 1.0f32, y: 0.0f32, z: 0.0f32 }, j, j, j, j, 2.0f32, 2.0f32, 0.0f32, 0.0f32) {
        Ok(_) => 0.0f32,
        Err(_) => 1.0f32,
    }
    let s1 = rv.x.to_string()
    println(s1.as_str())
    let s2 = rv.y.to_string()
    println(s2.as_str())
    let s3 = rv.z.to_string()
    println(s3.as_str())
    let s4 = big.x.to_string()
    println(s4.as_str())
    let s5 = big.w.to_string()
    println(s5.as_str())
    let s6 = zq.w.to_string()
    println(s6.as_str())
    let s7 = bad_w_err.to_string()
    println(s7.as_str())
}
""")
            sr = subprocess.run([str(SLIME_BIN), "run", str(pkg)], capture_output=True, text=True)
            self.assertEqual(sr.returncode, 0, f"slime probe failed: {sr.stdout}\n{sr.stderr}")
            vals = [float(ln.strip()) for ln in sr.stdout.strip().splitlines() if ln.strip()]
            self.assertEqual(len(vals), 7, sr.stdout)
            sl_rv = vals[0:3]
            sl_big = vals[3:5]
            sl_bad_w_err = vals[6]
            # Normal rotation matches within f32 tolerance
            for a, b in zip(sl_rv, js_res["rv"]):
                self.assertAlmostEqual(a, b, places=5)
            # Hypot-safe axis-angle matches JS Math.hypot on extreme axis
            with self.subTest("quat_from_axis_angle_f32_overflow"):
                self.assertAlmostEqual(
                    sl_big[0],
                    js_res["big"][0],
                    places=4,
                    msg=f"Slime quat_from_axis_angle([1e20,0,0], 1) overflowed f32! slime={sl_big} js={js_res['big']}",
                )
            # Unnormalized weights w=(2,2,0,0) rejected with Err matching transforms.mjs
            with self.subTest("lbs_skin_point_unnormalized_weights"):
                self.assertEqual(sl_bad_w_err, 1.0, "lbs_skin_point accepted unnormalized w=(2,2,0,0)!")


if __name__ == "__main__":
    unittest.main(verbosity=2)
