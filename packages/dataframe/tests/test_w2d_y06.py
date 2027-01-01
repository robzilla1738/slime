#!/usr/bin/env python3
"""Wave 2D regression test for Y06 exact-byte `MemoryLimit` enforcement
in `stream_parquet_group_sum` (when `used_k == max_rg_bytes` so `rem_v == 0`,
which previously collapsed into `0 == unlimited` sentinel semantics).
"""

from __future__ import annotations

import os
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


def read_varint(buf: bytes, pos: int) -> tuple[int, int]:
    val = 0
    shift = 0
    while True:
        b = buf[pos]
        pos += 1
        val |= (b & 0x7F) << shift
        if (b & 0x80) == 0:
            return val, pos
        shift += 7


def zigzag_decode(n: int) -> int:
    return (n >> 1) ^ -(n & 1)


def find_comp_size_offsets(footer: bytes) -> list[tuple[int, int, int]]:
    """Minimal Thrift Compact Protocol walker returning (byte_offset, byte_len, total_compressed_size)
    for every ColumnChunk.meta_data.total_compressed_size (field 7 inside field 3).
    Returns entries in row-group column order.
    """
    hits: list[tuple[int, int, int]] = []

    def skip_val(pos: int, fty: int) -> int:
        if fty in (1, 2):
            return pos
        if fty == 3:
            return pos + 1
        if fty in (4, 5, 6):
            _, pos = read_varint(footer, pos)
            return pos
        if fty == 7:
            return pos + 8
        if fty == 8:
            ln, pos = read_varint(footer, pos)
            return pos + ln
        if fty in (9, 10):
            hdr = footer[pos]
            pos += 1
            cnt = (hdr >> 4) & 0x0F
            ety = hdr & 0x0F
            if cnt == 15:
                cnt, pos = read_varint(footer, pos)
            for _ in range(cnt):
                pos = skip_val(pos, ety)
            return pos
        if fty == 11:
            hdr = footer[pos]
            pos += 1
            cnt, pos = read_varint(footer, pos) if hdr else (0, pos)
            if cnt:
                pos += 1  # kv types
            return pos
        if fty == 12:
            prev = 0
            while True:
                b = footer[pos]
                pos += 1
                if b == 0:
                    return pos
                d = (b >> 4) & 0x0F
                ft = b & 0x0F
                if d == 0:
                    zz, pos = read_varint(footer, pos)
                    prev = zigzag_decode(zz)
                else:
                    prev += d
                pos = skip_val(pos, ft)
        raise ValueError(f"unsupported thrift type {fty}")

    def parse_col_meta(pos: int) -> int:
        prev = 0
        while True:
            b = footer[pos]
            pos += 1
            if b == 0:
                return pos
            d = (b >> 4) & 0x0F
            ft = b & 0x0F
            if d == 0:
                zz, pos = read_varint(footer, pos)
                prev = zigzag_decode(zz)
            else:
                prev += d
            if prev == 7 and ft == 6:
                start = pos
                zz, end = read_varint(footer, pos)
                hits.append((start, end - start, zigzag_decode(zz)))
                pos = end
            else:
                pos = skip_val(pos, ft)

    def parse_col_chunk(pos: int) -> int:
        prev = 0
        while True:
            b = footer[pos]
            pos += 1
            if b == 0:
                return pos
            d = (b >> 4) & 0x0F
            ft = b & 0x0F
            if d == 0:
                zz, pos = read_varint(footer, pos)
                prev = zigzag_decode(zz)
            else:
                prev += d
            if prev == 3 and ft == 12:
                pos = parse_col_meta(pos)
            else:
                pos = skip_val(pos, ft)

    pos = 0
    prev = 0
    while True:
        b = footer[pos]
        pos += 1
        if b == 0:
            break
        d = (b >> 4) & 0x0F
        ft = b & 0x0F
        if d == 0:
            zz, pos = read_varint(footer, pos)
            prev = zigzag_decode(zz)
        else:
            prev += d
        if prev == 4 and ft == 9:
            hdr = footer[pos]
            pos += 1
            cnt = (hdr >> 4) & 0x0F
            if cnt == 15:
                cnt, pos = read_varint(footer, pos)
            for _ in range(cnt):
                rp = 0
                while True:
                    rb = footer[pos]
                    pos += 1
                    if rb == 0:
                        break
                    rd = (rb >> 4) & 0x0F
                    rft = rb & 0x0F
                    if rd == 0:
                        zz, pos = read_varint(footer, pos)
                        rp = zigzag_decode(zz)
                    else:
                        rp += rd
                    if rp == 1 and rft == 9:
                        ch = footer[pos]
                        pos += 1
                        cc = (ch >> 4) & 0x0F
                        if cc == 15:
                            cc, pos = read_varint(footer, pos)
                        for _ in range(cc):
                            pos = parse_col_chunk(pos)
                    else:
                        pos = skip_val(pos, rft)
        else:
            pos = skip_val(pos, ft)
    return hits


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: test_w2d_y06.py <path-to-dataframe-cli>", file=sys.stderr)
        return 2
    cli = sys.argv[1]
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        keys = ["alpha", "beta", "gamma", "delta"] * 60
        vals = [i * 3 + 1 for i in range(len(keys))]
        tbl = pa.table({"k": pa.array(keys, type=pa.string()), "v": pa.array(vals, type=pa.int64())})
        pq_path = tmp / "exact_mem.parquet"
        pq.write_table(tbl, pq_path, compression="NONE", use_dictionary=False, row_group_size=len(keys))

        data = pq_path.read_bytes()
        assert data[:4] == b"PAR1" and data[-4:] == b"PAR1"
        flen = struct.unpack_from("<I", data, len(data) - 8)[0]
        fstart = len(data) - 8 - flen
        footer = data[fstart : fstart + flen]
        hits = find_comp_size_offsets(footer)
        assert len(hits) == 2, hits
        ck = hits[0][2]
        cv_off, cv_len, cv = hits[1]
        assert ck > 0 and cv > 0, (ck, cv)
        want_total = ck + cv

        # 1. Exact total fits
        ok = run_cli(cli, tmp, ["stream-parquet", pq_path.name, "k", "v", str(want_total)])
        assert ok.returncode == 0 and f"rows={len(keys)} chunks=1 " in ok.stdout.decode(), (ok.stdout, ok.stderr)

        # 2. One byte short of total fails closed
        short = run_cli(cli, tmp, ["stream-parquet", pq_path.name, "k", "v", str(want_total - 1)])
        assert short.returncode != 0 and "memory limit" in (short.stdout + short.stderr).decode().lower(), (
            short.returncode,
            short.stderr,
        )

        # 3. Exact key-column byte budget (used_k == max_rg_bytes, rem_v == 0) fails closed
        eq_k = run_cli(cli, tmp, ["stream-parquet", pq_path.name, "k", "v", str(ck)])
        assert eq_k.returncode != 0 and "memory limit" in (eq_k.stdout + eq_k.stderr).decode().lower(), (
            eq_k.returncode,
            eq_k.stderr,
        )

        # 4. Adversarial spoofed-footer test: patch val column's footer total_compressed_size to 0
        #    so pre-check passes with `max_rg_bytes == ck` and `rem_v == Some(0)`.
        #    Pre-fix `0 == unlimited` bypassed the budget; post-fix `Some(0)` must fail closed.
        spoof_footer = footer[:cv_off] + b"\x00" + footer[cv_off + cv_len :]
        spoof_bytes = data[:fstart] + spoof_footer + struct.pack("<I", len(spoof_footer)) + b"PAR1"
        spoof_path = tmp / "spoof_zero_cv.parquet"
        spoof_path.write_bytes(spoof_bytes)
        spoof = run_cli(cli, tmp, ["stream-parquet", spoof_path.name, "k", "v", str(ck)])
        assert spoof.returncode != 0 and "memory limit" in (spoof.stdout + spoof.stderr).decode().lower(), (
            f"spoofed cv=0 bypassed MemoryLimit! rc={spoof.returncode} out={spoof.stdout!r} err={spoof.stderr!r}"
        )
        print(f"PASS exact-byte MemoryLimit (ck={ck}, cv={cv}, total={want_total}, spoof_cv0 rejected)")
    print("ALL WAVE 2D Y06 TESTS PASSED")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
