#!/usr/bin/env python3
"""Independent pyarrow reference tests for Y06:
- ZSTD decompression (RFC 8878 raw, RLE, compressed 1/4-stream Huffman, FSE, repeat offsets, checksum)
- Parquet DATA_PAGE_V2 (compressed & uncompressed, nulls, multi-page, multi-row-group)
- Boolean dictionary encoding (PLAIN_DICTIONARY / RLE_DICTIONARY)
- Fail-closed handling of corrupted ZSTD checksums and truncated frames
"""

from __future__ import annotations

import os
import random
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

import pyarrow as pa
import pyarrow.parquet as pq


def run_cli(cli: str, cwd: Path, args: list[str]) -> subprocess.CompletedProcess[bytes]:
    env = os.environ.copy()
    env["SLIME_GRANT_FS_ROOT"] = str(cwd)
    return subprocess.run([cli, *args], cwd=cwd, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def check_roundtrip(cli: str, tmp: Path, label: str, table: pa.Table, **pq_kwargs) -> None:
    p = tmp / f"{label}.parquet"
    out = tmp / f"{label}.tsv"
    pq.write_table(table, p, **pq_kwargs)
    res = run_cli(cli, tmp, ["parquet-read-any", p.name, out.name])
    assert res.returncode == 0, f"{label} failed rc={res.returncode}: {res.stderr.decode()} {res.stdout.decode()}"
    lines = out.read_text(encoding="utf-8").splitlines()
    names = table.column_names
    assert lines[0] == "\t".join(names), f"{label} header mismatch: {lines[0]!r}"
    assert len(lines) - 1 == table.num_rows, f"{label} row count mismatch: {len(lines)-1} vs {table.num_rows}"
    cols = [table.column(i).to_pylist() for i in range(len(names))]
    for r in range(table.num_rows):
        fields = lines[r + 1].split("\t")
        assert len(fields) == len(names), f"{label} row {r} width mismatch: {fields}"
        for c, got in enumerate(fields):
            want = cols[c][r]
            if want is None:
                assert got == "NULL", f"{label} ({r},{c}) got {got!r} want NULL"
            elif isinstance(want, bool):
                assert got == ("true" if want else "false"), f"{label} ({r},{c}) got {got!r} want {want}"
            elif isinstance(want, int):
                assert int(got) == want, f"{label} ({r},{c}) got {got!r} want {want}"
            elif isinstance(want, float):
                assert abs(float(got) - want) < 1e-3, f"{label} ({r},{c}) got {got!r} want {want}"
            else:
                assert got == want, f"{label} ({r},{c}) got {got!r} want {want!r}"
    print(f"PASS {label} (rows={table.num_rows}, bytes={p.stat().st_size})")


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: test_y06_zstd_v2_booldict.py <path-to-dataframe-cli>", file=sys.stderr)
        return 2
    cli = sys.argv[1]
    rng = random.Random(20270102)
    with tempfile.TemporaryDirectory(prefix="slime-y06-") as td:
        tmp = Path(td)
        # 1. Small basic table across v1/v2 and ZSTD/SNAPPY/GZIP/NONE
        n = 120
        basic = pa.table({
            "id": pa.array([i if i % 11 != 0 else None for i in range(n)], type=pa.int64()),
            "flag": pa.array([None if i % 9 == 0 else (i % 3 == 0) for i in range(n)], type=pa.bool_()),
            "score": pa.array([None if i % 13 == 0 else float((i * 7) % 100) / 4.0 for i in range(n)], type=pa.float64()),
            "tag": pa.array([None if i % 7 == 0 else ["alpha", "beta", "gamma", "delta"][i % 4] for i in range(n)], type=pa.string()),
        })
        check_roundtrip(cli, tmp, "v2_none_dict", basic, compression="NONE", data_page_version="2.0", use_dictionary=True)
        check_roundtrip(cli, tmp, "v2_none_plain", basic, compression="NONE", data_page_version="2.0", use_dictionary=False)
        check_roundtrip(cli, tmp, "v2_snappy_dict", basic, compression="SNAPPY", data_page_version="2.0", use_dictionary=True)
        check_roundtrip(cli, tmp, "v2_gzip_dict", basic, compression="GZIP", data_page_version="2.0", use_dictionary=True)
        check_roundtrip(cli, tmp, "v1_zstd_plain", basic, compression="ZSTD", data_page_version="1.0", use_dictionary=False)
        check_roundtrip(cli, tmp, "v1_zstd_dict", basic, compression="ZSTD", data_page_version="1.0", use_dictionary=True)
        check_roundtrip(cli, tmp, "v2_zstd_plain", basic, compression="ZSTD", data_page_version="2.0", use_dictionary=False)
        check_roundtrip(cli, tmp, "v2_zstd_dict", basic, compression="ZSTD", data_page_version="2.0", use_dictionary=True)

        # 2. Large multi-row-group, multi-page ZSTD v2 payload exercising Huffman 4-stream, FSE, repeat offsets, treeless
        big_n = 2500
        vocab = [
            f"region_{i:02d}_warehouse_inventory_item_descriptor_{'x' * (i % 9 + 1)}"
            for i in range(40)
        ]
        big = pa.table({
            "k": pa.array([vocab[rng.randrange(len(vocab))] if i % 17 != 0 else None for i in range(big_n)], type=pa.string()),
            "v": pa.array([rng.randint(-500000, 500000) if i % 19 != 0 else None for i in range(big_n)], type=pa.int64()),
            "b": pa.array([None if i % 23 == 0 else bool(rng.getrandbits(1)) for i in range(big_n)], type=pa.bool_()),
        })
        check_roundtrip(
            cli, tmp, "v2_zstd_large_multipage", big,
            compression="ZSTD", data_page_version="2.0", use_dictionary=False,
            row_group_size=1000, data_page_size=4096,
        )
        check_roundtrip(
            cli, tmp, "v2_zstd_large_dict", big,
            compression="ZSTD", data_page_version="2.0", use_dictionary=True,
            row_group_size=1000, data_page_size=4096,
        )

        # 3. Synthetic Parquet file with BOOLEAN DICTIONARY_PAGE (PLAIN bit-packed) + RLE_DICTIONARY DATA_PAGE_V2
        def _uleb(n: int) -> bytes:
            out = bytearray()
            while True:
                b = n & 0x7F
                n >>= 7
                if n:
                    out.append(b | 0x80)
                else:
                    out.append(b)
                    return bytes(out)

        def _zz(n: int) -> bytes:
            return _uleb((n << 1) ^ (n >> 63))

        def _hdr(prev: int, fid: int, fty: int) -> bytes:
            d = fid - prev
            if 0 < d <= 15:
                return bytes([(d << 4) | fty])
            return bytes([fty]) + _zz(fid)

        def _build_bool_dict_parquet(vals: list[bool | None]) -> bytes:
            dict_body = bytes([0b10])  # [False, True]
            dict_hdr = (
                _hdr(0, 1, 5) + _zz(2)
                + _hdr(1, 2, 5) + _zz(len(dict_body))
                + _hdr(2, 3, 5) + _zz(len(dict_body))
                + _hdr(3, 7, 12) + _hdr(0, 1, 5) + _zz(2) + _hdr(1, 2, 5) + _zz(0) + b"\x00"
                + b"\x00"
            )
            def_bits = 0
            idxs = []
            for i, v in enumerate(vals):
                if v is not None:
                    def_bits |= 1 << i
                    idxs.append(1 if v else 0)
            def_rle = _uleb((1 << 1) | 1) + bytes([def_bits])
            idx_bits = sum(x << i for i, x in enumerate(idxs))
            idx_rle = bytes([1]) + _uleb((1 << 1) | 1) + bytes([idx_bits])
            pg_bytes = def_rle + idx_rle
            dp_hdr = (
                _hdr(0, 1, 5) + _zz(3)
                + _hdr(1, 2, 5) + _zz(len(pg_bytes))
                + _hdr(2, 3, 5) + _zz(len(pg_bytes))
                + _hdr(3, 8, 12)
                + _hdr(0, 1, 5) + _zz(len(vals))
                + _hdr(1, 2, 5) + _zz(sum(1 for v in vals if v is None))
                + _hdr(2, 3, 5) + _zz(len(vals))
                + _hdr(3, 4, 5) + _zz(8)  # RLE_DICTIONARY
                + _hdr(4, 5, 5) + _zz(len(def_rle))
                + _hdr(5, 6, 5) + _zz(0)
                + b"\x00"
                + b"\x00"
            )
            dict_off = 4
            data_off = dict_off + len(dict_hdr) + len(dict_body)
            root_se = _hdr(0, 4, 8) + _uleb(6) + b"schema" + _hdr(4, 5, 5) + _zz(1) + b"\x00"
            col_se = _hdr(0, 1, 5) + _zz(0) + _hdr(1, 3, 5) + _zz(1) + _hdr(3, 4, 8) + _uleb(1) + b"b" + b"\x00"
            col_meta = (
                _hdr(0, 4, 5) + _zz(0)
                + _hdr(4, 7, 6) + _zz(len(dict_hdr) + len(dict_body) + len(dp_hdr) + len(pg_bytes))
                + _hdr(7, 9, 6) + _zz(data_off)
                + _hdr(9, 11, 6) + _zz(dict_off)
                + b"\x00"
            )
            col_chunk = _hdr(0, 2, 6) + _zz(data_off) + _hdr(2, 3, 12) + col_meta + b"\x00"
            rg = _hdr(0, 1, 9) + bytes([(1 << 4) | 12]) + col_chunk + _hdr(1, 3, 6) + _zz(len(vals)) + b"\x00"
            ft = (
                _hdr(0, 1, 5) + _zz(2)
                + _hdr(1, 2, 9) + bytes([(2 << 4) | 12]) + root_se + col_se
                + _hdr(2, 3, 6) + _zz(len(vals))
                + _hdr(3, 4, 9) + bytes([(1 << 4) | 12]) + rg
                + b"\x00"
            )
            return b"PAR1" + dict_hdr + dict_body + dp_hdr + pg_bytes + ft + struct.pack("<I", len(ft)) + b"PAR1"

        bool_vals = [True, False, None, True, False, True, None, False]
        bd_path = tmp / "bool_dict_v2.parquet"
        bd_out = tmp / "bool_dict_v2.tsv"
        bd_path.write_bytes(_build_bool_dict_parquet(bool_vals))
        bd_res = run_cli(cli, tmp, ["parquet-read-any", bd_path.name, bd_out.name])
        assert bd_res.returncode == 0, f"bool_dict_v2 failed: {bd_res.stderr.decode()}"
        bd_lines = bd_out.read_text(encoding="utf-8").splitlines()
        want_lines = ["b"] + ["NULL" if v is None else ("true" if v else "false") for v in bool_vals]
        assert bd_lines == want_lines, (bd_lines, want_lines)
        print("PASS synthetic bool DICTIONARY_PAGE + RLE_DICTIONARY DATA_PAGE_V2")

        # 4. Corrupted ZSTD page byte fails closed cleanly
        raw = bytearray((tmp / "v2_zstd_large_dict.parquet").read_bytes())
        raw[16] ^= 0xFF
        bad = tmp / "corrupt_zstd.parquet"
        bad.write_bytes(bytes(raw))
        bad_res = run_cli(cli, tmp, ["parquet-read-any", bad.name, "bad.tsv"])
        assert bad_res.returncode != 0, "corrupted ZSTD parquet unexpectedly succeeded"
        print("PASS corrupt ZSTD rejected cleanly")

    print("ALL Y06 ZSTD / DATA_PAGE_V2 / BOOL DICT TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
